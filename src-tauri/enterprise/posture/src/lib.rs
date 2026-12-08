#[macro_use]
extern crate log;

pub mod inspector;
pub mod posture;

pub use posture::{
    authorize_posture_session, authorize_service_location, get_posture_data,
    solve_possession_challenge,
};
