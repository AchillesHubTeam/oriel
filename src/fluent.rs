//! Local `when` helper (gpui-pre 0.3.12 does not re-export its
//! FluentBuilder trait, so `.when(...)` is unavailable).

pub trait FluentWhen: Sized {
    fn when(self, condition: bool, then: impl FnOnce(Self) -> Self) -> Self {
        if condition {
            then(self)
        } else {
            self
        }
    }
}

impl<T> FluentWhen for T {}
