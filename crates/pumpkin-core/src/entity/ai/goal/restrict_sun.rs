use super::{Controls, Goal};
use crate::entity::mob::Mob;
use crate::entity::mob::sun_burn;

/// Vanilla `RestrictSunGoal`: by day a bare-headed ground mob keeps its paths out of the sun.
#[derive(Default)]
pub struct RestrictSunGoal;

impl RestrictSunGoal {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    fn is_exposed(mob: &dyn Mob) -> bool {
        mob.get_entity().world.load().is_bright_outside()
            && !sun_burn::is_protected(mob)
            && mob
                .get_mob_entity()
                .steered()
                .navigator()
                .can_navigate_ground()
    }

    fn set_avoid_sun(mob: &dyn Mob, avoid_sun: bool) {
        mob.get_mob_entity()
            .steered()
            .navigator()
            .set_avoid_sun(avoid_sun);
    }
}

impl Goal for RestrictSunGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        Self::is_exposed(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        Self::is_exposed(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        Self::set_avoid_sun(mob, true);
    }

    fn stop(&mut self, mob: &dyn Mob) {
        // Vanilla only touches a ground navigation here.
        if mob
            .get_mob_entity()
            .steered()
            .navigator()
            .can_navigate_ground()
        {
            Self::set_avoid_sun(mob, false);
        }
    }

    fn controls(&self) -> Controls {
        Controls::empty()
    }
}
