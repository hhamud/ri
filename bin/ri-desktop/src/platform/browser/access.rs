//! Browser routing is session-local, independent of which conversation is visible.
//! Only sessions known to this authenticated desktop connection may allocate views.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    MissingSession,
    UnknownSession,
}
impl Denial {
    pub fn message(self) -> &'static str {
        match self {
            Self::MissingSession => "Browser command requires an explicit session ID",
            Self::UnknownSession => {
                "Browser command targets an unknown session; refresh the desktop session list"
            }
        }
    }
}
pub fn check(requested: Option<&str>, registered: bool) -> Result<(), Denial> {
    if requested.is_none_or(str::is_empty) {
        return Err(Denial::MissingSession);
    }
    if !registered {
        return Err(Denial::UnknownSession);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_known_sessions_are_required_not_screen_ownership() {
        assert_eq!(check(None, true), Err(Denial::MissingSession));
        assert_eq!(check(Some(""), true), Err(Denial::MissingSession));
        assert_eq!(check(Some("other"), false), Err(Denial::UnknownSession));
        assert_eq!(check(Some("background"), true), Ok(()));
    }
}
