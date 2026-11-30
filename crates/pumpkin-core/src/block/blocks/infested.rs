use std::sync::Arc;

use pumpkin_data::{
    Block, BlockId, BlockState, BlockStateId, Enchantment, Rotation,
    block_properties::{Axis, PaleOakWoodLikeProperties},
    entity::EntityType,
};
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
};

use crate::{
    block::{BlockBehaviour, BlockMetadata, BrokenArgs, OnPlaceArgs},
    world::World,
};

pub struct InfestedBlock;

impl BlockMetadata for InfestedBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::INFESTED_STONE,
            BlockId::INFESTED_COBBLESTONE,
            BlockId::INFESTED_STONE_BRICKS,
            BlockId::INFESTED_MOSSY_STONE_BRICKS,
            BlockId::INFESTED_CRACKED_STONE_BRICKS,
            BlockId::INFESTED_CHISELED_STONE_BRICKS,
            BlockId::INFESTED_DEEPSLATE,
        ]
        .into()
    }
}

impl BlockBehaviour for InfestedBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        if args.block == &Block::INFESTED_DEEPSLATE {
            let mut props = PaleOakWoodLikeProperties::default(args.block);
            props.axis = args.direction.to_axis();
            props.to_state_id(args.block)
        } else {
            args.block.default_state.id
        }
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        if block == &Block::INFESTED_DEEPSLATE {
            let mut props = PaleOakWoodLikeProperties::from_state_id(state_id);
            if matches!(
                rotation,
                Rotation::Clockwise90 | Rotation::CounterClockwise90
            ) {
                props.axis = match props.axis {
                    Axis::X => Axis::Z,
                    Axis::Z => Axis::X,
                    Axis::Y => Axis::Y,
                };
            }
            BlockState::from_id(props.to_state_id(block))
        } else {
            BlockState::from_id(state_id)
        }
    }

    fn broken(&self, args: BrokenArgs<'_>) {
        if args.player.gamemode.load() == GameMode::Creative
            || args
                .player
                .inventory()
                .held_item()
                .get_enchantment_level(&Enchantment::SILK_TOUCH)
                > 0
        {
            return;
        }
        Self::spawn_infestation(args.world, args.position);
    }
}

/// Each stone block with the infested block that looks like it.
const HOST_AND_INFESTED: [(&Block, &Block); 7] = [
    (&Block::STONE, &Block::INFESTED_STONE),
    (&Block::COBBLESTONE, &Block::INFESTED_COBBLESTONE),
    (&Block::STONE_BRICKS, &Block::INFESTED_STONE_BRICKS),
    (
        &Block::MOSSY_STONE_BRICKS,
        &Block::INFESTED_MOSSY_STONE_BRICKS,
    ),
    (
        &Block::CRACKED_STONE_BRICKS,
        &Block::INFESTED_CRACKED_STONE_BRICKS,
    ),
    (
        &Block::CHISELED_STONE_BRICKS,
        &Block::INFESTED_CHISELED_STONE_BRICKS,
    ),
    (&Block::DEEPSLATE, &Block::INFESTED_DEEPSLATE),
];

impl InfestedBlock {
    /// Vanilla `spawnInfestation`: a silverfish in a puff, unless block drops are off.
    pub fn spawn_infestation(world: &Arc<World>, position: &BlockPos) {
        if !world.level_info.load().game_rules.block_drops {
            return;
        }
        let pos = Vector3::new(
            f64::from(position.0.x) + 0.5,
            f64::from(position.0.y),
            f64::from(position.0.z) + 0.5,
        );
        let silverfish = crate::entity::r#type::from_type(
            &EntityType::SILVERFISH,
            pos,
            world,
            uuid::Uuid::new_v4(),
        );
        if world.spawn_entity(silverfish.clone()) {
            spawn_anim(silverfish.as_ref());
        }
    }

    #[must_use]
    pub fn is_infested(block: &Block) -> bool {
        HOST_AND_INFESTED
            .iter()
            .any(|(_, infested)| *infested == block)
    }

    /// Vanilla `isCompatibleHostBlock`.
    #[must_use]
    pub fn is_compatible_host_block(block: &Block) -> bool {
        HOST_AND_INFESTED.iter().any(|(host, _)| *host == block)
    }

    /// Vanilla `infestedStateByHost`: the look-alike, keeping a deepslate's axis.
    #[must_use]
    pub fn infested_state_by_host(host: &Block, state_id: BlockStateId) -> Option<BlockStateId> {
        let (_, infested) = HOST_AND_INFESTED.iter().find(|(block, _)| *block == host)?;
        Some(Self::with_same_axis(host, state_id, infested))
    }

    /// Vanilla `hostStateByInfested`.
    #[must_use]
    pub fn host_state_by_infested(
        infested: &Block,
        state_id: BlockStateId,
    ) -> Option<BlockStateId> {
        let (host, _) = HOST_AND_INFESTED
            .iter()
            .find(|(_, block)| *block == infested)?;
        Some(Self::with_same_axis(infested, state_id, host))
    }

    fn with_same_axis(from: &Block, state_id: BlockStateId, to: &Block) -> BlockStateId {
        if from == &Block::DEEPSLATE || from == &Block::INFESTED_DEEPSLATE {
            let axis = PaleOakWoodLikeProperties::from_state_id(state_id).axis;
            let mut props = PaleOakWoodLikeProperties::default(to);
            props.axis = axis;
            props.to_state_id(to)
        } else {
            to.default_state.id
        }
    }
}

/// Vanilla `Mob.spawnAnim`: the puff of a silverfish leaving or entering a block.
pub fn spawn_anim(entity: &dyn crate::entity::EntityBase) {
    let entity = entity.get_entity();
    entity.world.load().send_entity_status(
        entity,
        pumpkin_data::entity_status::EntityStatus::SilverfishMergeAnim,
        pumpkin_protocol::bedrock::server::ActorEventID::None,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_infested_blocks_map_onto_each_other() {
        assert!(InfestedBlock::is_compatible_host_block(&Block::STONE));
        assert!(!InfestedBlock::is_compatible_host_block(
            &Block::INFESTED_STONE
        ));
        assert!(!InfestedBlock::is_compatible_host_block(&Block::DIRT));
        assert!(InfestedBlock::is_infested(&Block::INFESTED_DEEPSLATE));
        assert!(!InfestedBlock::is_infested(&Block::DEEPSLATE));

        let stone = Block::STONE.default_state.id;
        let infested = InfestedBlock::infested_state_by_host(&Block::STONE, stone);
        assert_eq!(infested, Some(Block::INFESTED_STONE.default_state.id));
        assert_eq!(
            InfestedBlock::host_state_by_infested(&Block::INFESTED_STONE, infested.unwrap()),
            Some(stone)
        );
        assert_eq!(
            InfestedBlock::infested_state_by_host(&Block::DIRT, stone),
            None
        );
    }

    #[test]
    fn deepslate_keeps_its_axis_when_it_is_infested_and_cleared() {
        let mut props = PaleOakWoodLikeProperties::default(&Block::DEEPSLATE);
        props.axis = Axis::X;
        let sideways = props.to_state_id(&Block::DEEPSLATE);

        let infested = InfestedBlock::infested_state_by_host(&Block::DEEPSLATE, sideways).unwrap();
        let axis = PaleOakWoodLikeProperties::from_state_id(infested).axis;
        let back = InfestedBlock::host_state_by_infested(&Block::INFESTED_DEEPSLATE, infested);

        assert_eq!(Block::from_state_id(infested), &Block::INFESTED_DEEPSLATE);
        assert_eq!(axis, Axis::X);
        assert_eq!(back, Some(sideways));
    }
}
