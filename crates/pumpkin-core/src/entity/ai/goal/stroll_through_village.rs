use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::ChunkHeightmapType;
use pumpkin_world::poi::SectionPos;
use rand::RngExt;

use super::{Controls, Goal, GoalReach, to_goal_ticks};
use crate::entity::ai::util::land_random_pos;
use crate::entity::mob::Mob;
use crate::world::World;

/// How far from the wanted spot the mob stops heading for it.
const ARRIVAL_DISTANCE: f64 = 10.0;

/// Vanilla `StrollThroughVillageGoal`: by night a mob near a village wanders into it.
pub struct StrollThroughVillageGoal {
    interval: i32,
    wanted_pos: Option<BlockPos>,
}

impl StrollThroughVillageGoal {
    #[must_use]
    pub const fn new(interval: i32) -> Self {
        Self {
            interval: to_goal_ticks(interval),
            wanted_pos: None,
        }
    }

    /// Vanilla `getHeightmapPos(MOTION_BLOCKING_NO_LEAVES, pos)`.
    fn surface(world: &World, x: i32, z: i32) -> BlockPos {
        BlockPos::new(
            x,
            world.get_heightmap_height(ChunkHeightmapType::MotionBlockingNoLeaves, x, z),
            z,
        )
    }

    fn move_to(mob: &dyn Mob, pos: BlockPos) -> bool {
        let mob_entity = mob.get_mob_entity();
        mob_entity
            .steered()
            .navigator()
            .move_to_pos(pos, 1.0, &mob_entity.living_entity)
    }

    /// Vanilla `moveRandomly`: anywhere on the surface within eight blocks.
    fn move_randomly(mob: &dyn Mob, world: &World) {
        let pos = mob.get_entity().block_pos.load();
        let mut random = mob.get_random();
        let x = pos.0.x - 8 + random.random_range(0..16);
        let z = pos.0.z - 8 + random.random_range(0..16);
        Self::move_to(mob, Self::surface(world, x, z));
    }
}

/// Vanilla's next waypoint: ten blocks from the mob along the way to the wanted spot.
#[must_use]
pub fn next_waypoint(mob_pos: Vector3<f64>, wanted: Vector3<f64>) -> Vector3<f64> {
    let nearer = (mob_pos - wanted) * 0.4 + wanted;
    (nearer - mob_pos).normalize() * ARRIVAL_DISTANCE + mob_pos
}

impl Goal for StrollThroughVillageGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let entity = mob.get_entity();
        if mob.get_controlling_passenger().is_some() {
            return false;
        }
        let world = entity.world.load_full();
        if world.is_bright_outside() || mob.get_random().random_range(0..self.interval) != 0 {
            return false;
        }
        if !world.is_close_to_village(&entity.block_pos.load(), 6) {
            return false;
        }
        self.wanted_pos = land_random_pos::get_pos_weighted(mob, 15, 7, |pos| {
            -f64::from(world.sections_to_village(SectionPos::of(&pos)))
        })
        .map(BlockPos::floored_v);
        self.wanted_pos.is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(wanted) = self.wanted_pos else {
            return false;
        };
        let steered = mob.get_mob_entity().steered();
        let navigator = steered.navigator();
        !navigator.is_done() && navigator.get_target_pos() == Some(wanted)
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(wanted) = self.wanted_pos else {
            return;
        };
        let entity = mob.get_entity();
        let mob_pos = entity.pos.load();
        let arrived = wanted.to_centered_f64().squared_distance_to_vec(&mob_pos)
            < ARRIVAL_DISTANCE * ARRIVAL_DISTANCE;
        if arrived || !mob.get_mob_entity().steered().navigator().is_done() {
            return;
        }
        let bottom_center = Vector3::new(
            f64::from(wanted.0.x) + 0.5,
            f64::from(wanted.0.y),
            f64::from(wanted.0.z) + 0.5,
        );
        let waypoint = BlockPos::floored_v(next_waypoint(mob_pos, bottom_center));
        let world = entity.world.load_full();
        if !Self::move_to(mob, Self::surface(&world, waypoint.0.x, waypoint.0.z)) {
            Self::move_randomly(mob, &world);
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach {
            speed: 1.0,
            ..GoalReach::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_waypoint_is_ten_blocks_towards_the_wanted_spot() {
        let waypoint = next_waypoint(Vector3::new(0.0, 64.0, 0.0), Vector3::new(40.0, 64.0, 0.0));

        assert!((waypoint.x - 10.0).abs() < 1e-9);
        assert!((waypoint.y - 64.0).abs() < 1e-9);
        assert!(waypoint.z.abs() < 1e-9);
    }

    #[test]
    fn the_interval_is_counted_in_goal_ticks() {
        assert_eq!(StrollThroughVillageGoal::new(200).interval, 100);
    }
}
