//! Vanilla `SpellcasterIllager`: the casting timer, the synced spell id and the two goal shapes
//! every spell is built from.

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};

use pumpkin_data::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;

use crate::entity::{
    Entity, EntityBase,
    ai::goal::{Controls, Goal},
    mob::Mob,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IllagerSpell {
    None = 0,
    SummonVex = 1,
    Fangs = 2,
    Wololo = 3,
    Disappear = 4,
    Blindness = 5,
}

impl IllagerSpell {
    #[must_use]
    pub const fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::SummonVex,
            2 => Self::Fangs,
            3 => Self::Wololo,
            4 => Self::Disappear,
            5 => Self::Blindness,
            _ => Self::None,
        }
    }
}

pub struct SpellcasterData {
    spell_casting_tick_count: AtomicI32,
    current_spell: AtomicU8,
    /// `getCastingSoundEvent`.
    casting_sound: Sound,
}

impl SpellcasterData {
    #[must_use]
    pub const fn new(casting_sound: Sound) -> Self {
        Self {
            spell_casting_tick_count: AtomicI32::new(0),
            current_spell: AtomicU8::new(IllagerSpell::None as u8),
            casting_sound,
        }
    }

    pub fn is_casting(&self) -> bool {
        self.casting_time() > 0
    }

    pub fn casting_time(&self) -> i32 {
        self.spell_casting_tick_count.load(Ordering::Relaxed)
    }

    pub fn set_casting_time(&self, ticks: i32) {
        self.spell_casting_tick_count
            .store(ticks, Ordering::Relaxed);
    }

    pub fn current_spell(&self) -> IllagerSpell {
        IllagerSpell::from_u8(self.current_spell.load(Ordering::Relaxed))
    }

    /// `setIsCastingSpell`: the id the client reads for the arm pose and the particles.
    pub fn set_spell(&self, entity: &Entity, spell: IllagerSpell) {
        self.current_spell.store(spell as u8, Ordering::Relaxed);
        entity.set_synced_data(
            pumpkin_data::tracked_data::evoker::SPELL_CASTING_ID,
            spell as u8 as i8,
        );
    }

    /// The `customServerAiStep` part.
    pub fn tick_down(&self) {
        let ticks = self.casting_time();
        if ticks > 0 {
            self.set_casting_time(ticks - 1);
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("SpellTicks", self.casting_time());
    }

    pub fn read_nbt(&self, nbt: &NbtCompound) {
        self.set_casting_time(nbt.get_int("SpellTicks").unwrap_or(0));
    }
}

/// Picks who a casting mob faces when it has no attack target.
pub type FallbackLook = fn(&dyn Mob) -> Option<Arc<dyn EntityBase>>;

/// `SpellcasterCastingSpellGoal`: stands still and faces the target while the timer runs.
pub struct CastingSpellGoal {
    /// Who to face when there is no attack target; the evoker looks at its sheep.
    fallback_look: Option<FallbackLook>,
}

impl CastingSpellGoal {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            fallback_look: None,
        }
    }

    #[must_use]
    pub const fn with_fallback_look(mut self, look: FallbackLook) -> Self {
        self.fallback_look = Some(look);
        self
    }
}

impl Default for CastingSpellGoal {
    fn default() -> Self {
        Self::new()
    }
}

impl Goal for CastingSpellGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.as_spellcaster()
            .is_some_and(SpellcasterData::is_casting)
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().steered().navigator().stop();
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(data) = mob.as_spellcaster() {
            data.set_spell(mob.get_entity(), IllagerSpell::None);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let mob_entity = mob.get_mob_entity();
        let Some(target) = mob_entity
            .get_target()
            .or_else(|| self.fallback_look.and_then(|look| look(mob)))
        else {
            return;
        };
        mob_entity
            .look_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .look_at_entity_with_range(
                &target,
                mob.get_max_head_rotation(),
                mob.get_max_look_pitch_change(),
            );
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }
}

/// What a `SpellcasterUseSpellGoal` subclass supplies.
pub trait Spell: Send + Sync {
    /// `canUse`. `ready` is the shared part: not already casting and past the interval.
    fn can_use(&mut self, mob: &dyn Mob, ready: bool) -> bool {
        ready && has_living_target(mob)
    }

    /// The part of `canContinueToUse` next to the warm-up check.
    fn can_continue(&mut self, mob: &dyn Mob) -> bool {
        has_living_target(mob)
    }

    fn on_start(&mut self, _mob: &dyn Mob) {}

    fn on_stop(&mut self, _mob: &dyn Mob) {}

    fn perform(&mut self, mob: &dyn Mob);

    fn warmup_time(&self) -> i32 {
        20
    }

    fn casting_time(&self) -> i32;

    fn casting_interval(&self) -> i32;

    fn prepare_sound(&self) -> Sound;

    fn spell(&self) -> IllagerSpell;
}

#[must_use]
pub fn has_living_target(mob: &dyn Mob) -> bool {
    mob.get_mob_entity()
        .get_target()
        .is_some_and(|target| target.get_entity().is_alive())
}

pub struct UseSpellGoal<S: Spell> {
    spell: S,
    attack_warmup_delay: i32,
    next_attack_tick_count: i32,
}

impl<S: Spell> UseSpellGoal<S> {
    #[must_use]
    pub const fn new(spell: S) -> Self {
        Self {
            spell,
            attack_warmup_delay: 0,
            next_attack_tick_count: 0,
        }
    }
}

impl<S: Spell> Goal for UseSpellGoal<S> {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(data) = mob.as_spellcaster() else {
            return false;
        };
        let age = mob.get_entity().tick_count.load(Ordering::Relaxed);
        let ready = !data.is_casting() && age >= self.next_attack_tick_count;
        self.spell.can_use(mob, ready)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.spell.can_continue(mob) && self.attack_warmup_delay > 0
    }

    fn start(&mut self, mob: &dyn Mob) {
        let Some(data) = mob.as_spellcaster() else {
            return;
        };
        let entity = mob.get_entity();
        self.attack_warmup_delay = self.get_tick_count(self.spell.warmup_time());
        data.set_casting_time(self.spell.casting_time());
        self.next_attack_tick_count =
            entity.tick_count.load(Ordering::Relaxed) + self.spell.casting_interval();
        entity.play_sound(self.spell.prepare_sound());
        data.set_spell(entity, self.spell.spell());
        self.spell.on_start(mob);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        self.spell.on_stop(mob);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.attack_warmup_delay -= 1;
        if self.attack_warmup_delay == 0 {
            self.spell.perform(mob);
            if let Some(data) = mob.as_spellcaster() {
                mob.get_entity().play_sound(data.casting_sound);
            }
        }
    }
}
