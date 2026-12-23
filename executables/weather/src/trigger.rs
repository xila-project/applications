//! Which window events start a search.

use wasm::EventCode;

pub fn should_refresh(
    event_code: u32,
    target_is_refresh_button: bool,
    target_is_city_input: bool,
) -> bool {
    // The city field sends `Ready` for Enter and for the check mark of the
    // on-screen keyboard.
    (event_code == EventCode::Clicked as u32 && target_is_refresh_button)
        || (event_code == EventCode::Ready as u32
            && (target_is_refresh_button || target_is_city_input))
}

#[cfg(test)]
mod tests {
    use super::{EventCode, should_refresh};

    #[test]
    fn refresh_click_triggers_update() {
        assert!(should_refresh(EventCode::Clicked as u32, true, false));
    }

    #[test]
    fn city_input_ready_triggers_update() {
        assert!(should_refresh(EventCode::Ready as u32, false, true));
    }

    #[test]
    fn unrelated_event_does_not_trigger_update() {
        assert!(!should_refresh(0, false, false));
        // The city field draws itself; a drawing event must not search.
        assert!(!should_refresh(
            EventCode::DrawTaskAdded as u32,
            false,
            true
        ));
    }
}
