//! The parts of the Sensor Node that do not touch a device. The program
//! `sensor_node` connects them to the GPIO lines, the one-wire buses and the
//! MQTT device of Xila.

pub mod configuration;
pub mod contact;
pub mod sensor;
