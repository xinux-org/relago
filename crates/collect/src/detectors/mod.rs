// Every detector, as constructors: the daemon and the tests take them from
// here, and nothing else names a detector

mod crash1;
mod mem1;
mod mem2;
mod svc;

use crate::Detector;

pub type Make = fn() -> Box<dyn Detector>;

pub const ALL: &[Make] = &[
    crash1::make,
    mem1::make,
    mem2::make,
    svc::make_system,
    svc::make_user,
];
