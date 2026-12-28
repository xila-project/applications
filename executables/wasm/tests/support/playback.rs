//! A playback device that mixes into memory, for the guests that play tones.
use core::{pin::Pin, time::Duration};
use xila::{executable::ExecutableContext, task::TaskIdentifier};

/// Mount the device at the path that the guests open.
pub async fn mount(
    context: &ExecutableContext,
    task: TaskIdentifier,
) -> Pin<&'static audio::AudioSystem> {
    let system = Box::leak(Box::new(audio::AudioSystem::new().unwrap()));
    let system = Pin::static_ref(system);
    let device = audio::AudioStreamDevice::new(system);
    context
        .virtual_file_system
        .mount_character_device(task, "/devices/audio/playback", device)
        .await
        .unwrap();
    system
}

/// Reserve each stream, so that a guest finds none until the result is dropped.
pub fn reserve_streams(system: Pin<&'static audio::AudioSystem>) -> impl Sized {
    [(); 4].map(|()| system.get_ref().open_stream().unwrap())
}

/// Mix until the output contains a sound.
pub async fn hear(system: Pin<&audio::AudioSystem>) {
    let mut output = system.open_output().unwrap();
    let mut bytes = [0u8; 1024];
    for _ in 0..1000 {
        system.mix_next_block().unwrap();
        let count = output.with_consumer(|consumer| consumer.read(&mut bytes));
        if bytes[..count].iter().any(|byte| *byte != 0) {
            return;
        }
        xila::task::sleep(Duration::from_millis(3)).await;
    }
    panic!("the guest played no sound");
}
