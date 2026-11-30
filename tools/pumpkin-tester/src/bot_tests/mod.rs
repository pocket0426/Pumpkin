mod barrel_loot;
mod bed_villager;
mod bell_ring;
mod block_tuning_and_invert;
mod commands_and_gamemode;
mod dripstone_mud;
mod embedded_stop;
mod login_and_movement;
mod loot_tables;
mod piglin_anger;
mod player_actions;
mod polar_bear;
mod sheep_shearing;
mod shulker_lid;
mod sign_authorization;
mod snow_golem;
mod spawner_data;
mod status_ping;
mod world_interaction;

use std::{net::SocketAddr, sync::Arc};

use pumpkin_core::server::Server;
use pumpkin_gametest::GameTestRunner;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

/// Ticks until the chunk of `origin` and its eight neighbours are loaded. An entity in a
/// chunk that is not loaded does not tick, and right after a bot joined the chunks around
/// it are still on their way: a mob that crosses into one freezes there.
fn wait_for_neighbour_chunks(
    server: &Arc<Server>,
    world: &pumpkin_core::world::World,
    origin: BlockPos,
) -> Result<(), String> {
    let chunk = origin.chunk_position();
    let loaded = || {
        (-1..=1).all(|dx| {
            (-1..=1).all(|dz| {
                world
                    .level
                    .is_chunk_loaded(&pumpkin_util::math::vector2::Vector2::new(
                        chunk.x + dx,
                        chunk.y + dz,
                    ))
            })
        })
    };
    for _ in 0..600 {
        if loaded() {
            return Ok(());
        }
        server.tick();
        // Chunks are generated on other threads: ticking alone does not give them time.
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!("The chunks around {origin:?} never loaded"))
}

/// A position `distance` blocks from `origin` on X and Z that stays in `origin`'s chunk, which is
/// loaded when the bot stands in it. Its neighbours may still be loading.
fn offset_within_chunk(origin: BlockPos, distance: i32) -> BlockPos {
    let towards_middle = |coordinate: i32| {
        if coordinate.rem_euclid(16) < 8 {
            distance
        } else {
            -distance
        }
    };
    origin.offset(Vector3::new(
        towards_middle(origin.0.x),
        0,
        towards_middle(origin.0.z),
    ))
}

pub async fn run_bot_tests(
    server: &Arc<Server>,
    addr: SocketAddr,
    runner: &mut GameTestRunner,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    crate::progress("status_ping");
    status_ping::run_bot_status_ping_test(addr, summary_lines).await?;

    crate::progress("login_and_movement");
    let (mut bot1, bot2) =
        login_and_movement::run_login_and_movement_tests(server, addr, summary_lines).await?;

    crate::progress("commands_and_gamemode");
    commands_and_gamemode::run_commands_and_gamemode_tests(
        server,
        &mut bot1,
        runner,
        summary_lines,
    )
    .await?;

    crate::progress("loot_tables");
    loot_tables::run_loot_table_tests(server, &mut bot1, summary_lines).await?;

    crate::progress("world_interaction");
    world_interaction::run_world_interaction_tests(server, &mut bot1, summary_lines).await?;

    crate::progress("sheep_shearing");
    sheep_shearing::run_sheep_shearing_test(server, summary_lines)?;
    crate::progress("snow_golem");
    snow_golem::run_snow_golem_shearing_test(server, summary_lines)?;
    crate::progress("bed_villager");
    bed_villager::run_bed_kicks_sleeping_villager_test(server, summary_lines)?;
    crate::progress("shulker_lid");
    shulker_lid::run_shulker_lid_pushes_entity_test(server, summary_lines)?;
    crate::progress("dripstone_mud");
    dripstone_mud::run_dripstone_dries_mud_test(server, summary_lines)?;
    crate::progress("bell_ring");
    bell_ring::run_bell_ring_test(server, summary_lines)?;
    crate::progress("barrel_loot");
    barrel_loot::run_barrel_loot_test(server, summary_lines)?;
    crate::progress("spawner_data");
    spawner_data::run_spawner_data_test(server, summary_lines)?;
    crate::progress("piglin_anger");
    piglin_anger::run_piglin_anger_test(server, summary_lines)?;
    crate::progress("vex_charge");
    vex_charge::run_vex_charge_test(server, summary_lines)?;
    crate::progress("xp_orb_merge");
    xp_orb_merge::run_xp_orb_merge_test(server, summary_lines)?;
    crate::progress("hoglin_brain");
    hoglin_brain::run_hoglin_brain_test(server, summary_lines)?;
    crate::progress("guardian_beam");
    guardian_beam::run_guardian_beam_test(server, summary_lines)?;
    crate::progress("slime_chase");
    slime_chase::run_slime_chase_test(server, summary_lines)?;

    crate::progress("polar_bear");
    polar_bear::run_polar_bear_defense_test(server, &bot1, summary_lines)?;

    crate::progress("block_tuning_and_invert");
    block_tuning_and_invert::run_block_tuning_and_invert_tests(server, &mut bot1, summary_lines)
        .await?;

    crate::progress("allay");
    allay::run_allay_interaction_test(server, &mut bot1, summary_lines).await?;

    crate::progress("player_actions");
    player_actions::run_player_actions_and_disconnect_tests(server, bot1, bot2, summary_lines)
        .await?;

    crate::progress("sign_authorization");
    sign_authorization::run_sign_authorization_tests(server, addr, summary_lines).await?;

    crate::progress("embedded_stop");
    embedded_stop::run_embedded_stop_test(summary_lines).await?;

    Ok(())
}
mod allay;
mod guardian_beam;
mod hoglin_brain;
mod slime_chase;
mod vex_charge;
mod xp_orb_merge;
