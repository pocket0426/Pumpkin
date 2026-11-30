use std::sync::Arc;

use pumpkin_core::{
    entity::{Entity, EntityBase, mob::vex::VexEntity},
    server::Server,
    world::BlockFlags,
};
use pumpkin_data::{Block, dimension::Dimension, entity::EntityType};
use pumpkin_util::{GameMode, math::vector3::Vector3};

/// A vex above a stone shell charges straight through it at the player inside.
/// Whether a dive ends in a hit depends on the angle (as in vanilla), so the hit itself is
/// covered by a unit test and this checks the flight.
pub fn run_vex_charge_test(
    server: &Arc<Server>,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let player = world
        .get_player_by_name("TestBot1")
        .ok_or("Could not find TestBot1 for the vex charge test")?;
    // The vex is handed its target, the bystander is kept from becoming a second one.
    let bystander = world.get_player_by_name("TestBot2");
    let bystander_gamemode = bystander.as_ref().map(|other| other.gamemode.load());
    if let Some(other) = &bystander {
        other.set_gamemode(GameMode::Creative);
    }
    let origin = player.get_entity().block_pos.load();
    // A vex that wandered over the border of a chunk still on its way froze there.
    super::wait_for_neighbour_chunks(server, &world, origin)?;
    // A closed stone shell two blocks thick around a small cell for the bot, and open air
    // above it for the vex. With a mere ceiling the vex sometimes wandered off and dived in
    // from the side, or caught sight of the player and then lost it again.
    let mut previous = Vec::new();
    for dx in -3..=3i32 {
        for dz in -3..=3i32 {
            for dy in -2..=7 {
                let pos = origin.offset(Vector3::new(dx, dy, dz));
                let in_cell = dx.abs() <= 1 && dz.abs() <= 1 && (0..=2).contains(&dy);
                let block = if in_cell || dy >= 5 {
                    &Block::AIR
                } else {
                    &Block::STONE
                };
                previous.push((pos, world.get_block_state_id(&pos)));
                world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
            }
        }
    }

    let vex = VexEntity::new(Entity::new(
        world.clone(),
        origin.to_f64().add_raw(0.5, 6.0, 0.5),
        &EntityType::VEX,
    ));
    if !world.spawn_entity(vex.clone()) {
        return Err("Could not spawn the test vex".into());
    }
    player.set_gamemode(GameMode::Survival);
    let health_before = player.living_entity.health.load();
    let target: Arc<dyn EntityBase> = player.clone();
    vex.mob_entity.set_target(Some(target));

    let Flight {
        charged,
        was_inside_stone,
        closest,
        trace,
    } = fly(server, &world, &vex, &player);
    let vex_pos = vex.get_entity().pos.load();
    let no_gravity = vex.get_entity().has_no_gravity();

    vex.get_entity().remove();
    player.set_gamemode(GameMode::Creative);
    player.living_entity.set_health(health_before);
    if let (Some(other), Some(gamemode)) = (&bystander, bystander_gamemode) {
        other.set_gamemode(gamemode);
    }
    for (pos, state) in previous {
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
    }
    if !charged || !was_inside_stone || closest >= 1.0 || !no_gravity {
        return Err(format!(
            "Vex above a stone shell: charged={charged}, passed through stone={was_inside_stone}, no gravity={no_gravity} (all expected true), closest to the player's eyes={closest:.2} (expected under 1); vex ended at {vex_pos:?}, player block at {origin:?}, player now at {:?}, vex velocity {:?}, vex target set={}",
            player.get_entity().pos.load(),
            vex.get_entity().velocity.load(),
            vex.mob_entity.get_target().is_some()
        ) + "; flight: "
            + &trace.join(" | "));
    }

    summary_lines.push("[PASS] bot:vex_charges_through_blocks".into());
    Ok(())
}

struct Flight {
    charged: bool,
    was_inside_stone: bool,
    closest: f64,
    /// What the vex was doing every second, for a failure message.
    trace: Vec<String>,
}

fn fly(
    server: &Arc<Server>,
    world: &pumpkin_core::world::World,
    vex: &Arc<VexEntity>,
    player: &Arc<pumpkin_core::entity::player::Player>,
) -> Flight {
    let mut flight = Flight {
        charged: false,
        was_inside_stone: false,
        closest: f64::MAX,
        trace: Vec::new(),
    };
    let mut ticks_without_target = 0;
    for tick in 0..400 {
        // A vex inside stone cannot see, and its own target goals let go of what they
        // cannot see: the target is held for it, the test is about the flight.
        let target: Arc<dyn EntityBase> = player.clone();
        vex.mob_entity.set_target(Some(target));
        server.tick();
        flight.charged |= vex.is_charging();
        ticks_without_target += i32::from(vex.mob_entity.get_target().is_none());
        let vex_entity = vex.get_entity();
        let pos = vex_entity.pos.load();
        flight.was_inside_stone |= world.get_block(&vex_entity.block_pos.load()) == &Block::STONE;
        flight.closest = flight.closest.min(
            pos.squared_distance_to_vec(&player.get_entity().get_eye_pos())
                .sqrt(),
        );
        if tick % 20 == 0 {
            flight.trace.push(format!(
                "t{tick} ({:.1},{:.1},{:.1}) charging={} wanted={} lost target on {ticks_without_target} ticks",
                pos.x,
                pos.y,
                pos.z,
                vex.is_charging(),
                vex.has_wanted(),
            ));
        }
        if flight.charged && flight.was_inside_stone && flight.closest < 1.0 {
            break;
        }
    }
    flight
}
