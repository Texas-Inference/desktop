//! Headless host for integration tests (spec section 5).
//!
//! `ti-testhost` runs `ti-core` without Tauri: [`scripted`] replays a fixture
//! timeline as `CoreEvent`s (the same timeline the UI's browser build plays),
//! [`mock_upstream`] is the scripted model on loopback, and [`it`] runs the
//! real `Core` with the real `ti-agent` and a scripted UI for IT-01 to IT-28.

pub mod it;
pub mod mock_upstream;
pub mod scripted;

#[cfg(test)]
mod tests {
    #[test]
    fn links_against_ti_core() {
        let report = ti_core::smoke::SmokeReport::phase1(vec!["chat".into()]);
        assert!(report.ui_rendered);
    }
}
