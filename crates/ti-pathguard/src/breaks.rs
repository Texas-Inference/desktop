//! Deliberate fault points for the `breaks` job (spec 12), same rules as
//! `ti-core`'s `breaks.rs`: `ti_break!("<id>")` is true only with the
//! `breaks` feature and `TI_BREAK=<id>`, and the feature never compiles
//! without debug assertions.

#[cfg(all(feature = "breaks", any(not(debug_assertions), ti_release)))]
compile_error!("the `breaks` feature is for test builds only and never ships in a release build");

#[cfg(feature = "breaks")]
macro_rules! ti_break {
    ($id:literal) => {
        std::env::var("TI_BREAK").is_ok_and(|value| value == $id)
    };
}

#[cfg(not(feature = "breaks"))]
macro_rules! ti_break {
    ($id:literal) => {
        false
    };
}
