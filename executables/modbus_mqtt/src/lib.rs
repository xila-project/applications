//! Reads registers of Modbus TCP devices for a service that publishes them
//! over MQTT. The program `modbus_mqtt` connects these parts to the network
//! devices of Xila.

pub mod configuration;
pub mod modbus;
pub mod register;
pub mod topic;
