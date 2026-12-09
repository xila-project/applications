//! Serpent, a snake-style game. This library holds the rules and the helpers
//! that do not depend on the graphics interface, so that host tests cover them.
#![no_std]

pub mod game;
pub mod input;
pub mod layout;
pub mod measurement;
pub mod score;
pub mod tone;
