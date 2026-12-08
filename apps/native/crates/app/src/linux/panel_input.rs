//! Compatibility re-exports for the shell text-input implementation that
//! generalized the original Linux panel field.
pub(crate) use pm_shell::text_input::{Edit, TextInputView as Field};

impl From<crate::v4_compile::NumberFacts> for pm_shell::text_input::NumberFacts {
    fn from(facts: crate::v4_compile::NumberFacts) -> Self {
        Self {
            value: facts.value,
            step: facts.step,
            speed: facts.speed,
            min: facts.min,
            max: facts.max,
            precision: facts.precision,
        }
    }
}
