//! Deliberate fault points for the `breaks` job (spec 12).
//!
//! `ti_break!("<id>")` is `true` only when the crate is built with the
//! `breaks` feature and `TI_BREAK=<id>` is set at run time. Without the
//! feature it expands to `false`, so the id is not compiled in and the faulty
//! branch is removed. Each id has `tests/breaks/<id>.toml`, which names the
//! test that must fail while the break is active.

#[cfg(all(feature = "breaks", any(not(debug_assertions), ti_release)))]
compile_error!("the `breaks` feature is for test builds only and never ships in a release build");

// `test-upstream` is refused in any build marked for release
// (`TI_RELEASE_BUILD=1` sets `cfg(ti_release)` in build.rs). It is not tied
// to debug assertions, because the CI-08 updater rehearsal builds release
// binaries with test-only features and does not set `TI_RELEASE_BUILD`.
#[cfg(all(feature = "test-upstream", ti_release))]
compile_error!(
    "the `test-upstream` feature is for test builds only and never ships in a release build"
);

/// True when the named break is active (test builds with `breaks` only).
#[cfg(feature = "breaks")]
macro_rules! ti_break {
    ($id:literal) => {
        $crate::breaks::active($id)
    };
}

/// Always false without the `breaks` feature.
#[cfg(not(feature = "breaks"))]
macro_rules! ti_break {
    ($id:literal) => {
        false
    };
}

#[cfg(feature = "breaks")]
pub fn active(id: &str) -> bool {
    std::env::var("TI_BREAK").is_ok_and(|value| value == id)
}

#[cfg(feature = "breaks")]
tokio::task_local! {
    /// Carries the client's `Authorization` header from the model proxy to
    /// the pooled transport, only while `model-proxy-forward-auth` is active.
    pub static FORWARDED_AUTH: Option<reqwest::header::HeaderValue>;
}

#[cfg(test)]
mod tests {
    #[test]
    fn breaks_are_off_without_the_variable() {
        // TI_BREAK names one id at a time; an unknown id is never active.
        let active = ti_break!("no-such-break");
        assert!(!std::hint::black_box(active));
    }
}
