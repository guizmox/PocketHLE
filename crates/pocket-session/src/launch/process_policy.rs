//! Only managed images enter this decision. A child path is independent of
//! the optional parent handshake.
use super::Frontend;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Managed {
    Run,
    Native,
    Reject,
}

pub(super) fn managed(frontend: Frontend, child: bool, restoring: bool) -> Managed {
    match (frontend, child, restoring) {
        (_, false, _) | (_, _, true) => Managed::Run,
        (Frontend::Desktop, true, false) => Managed::Native,
        (Frontend::Android, true, false) => Managed::Reject,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_roots_and_restores_bypass_cpu_selection() {
        for frontend in [Frontend::Android, Frontend::Desktop] {
            for (child, restore) in [(false, false), (false, true), (true, true)] {
                assert_eq!(managed(frontend, child, restore), Managed::Run);
            }
        }
    }

    #[test]
    fn ordinary_managed_children_keep_the_frontend_contract() {
        assert_eq!(managed(Frontend::Desktop, true, false), Managed::Native);
        assert_eq!(managed(Frontend::Android, true, false), Managed::Reject);
    }
}
