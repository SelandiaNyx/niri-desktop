//! Keep existing idle registrations on a failed flush. The event loop owns
//! the connection, so it cannot dispatch candidate events during the switch.
//! Retired objects are also filtered by identity in the event callback.

use super::EffectsError;

pub(super) fn replace<T>(
    active: &mut Vec<T>,
    next: Vec<T>,
    flush: impl FnOnce() -> Result<(), EffectsError>,
    destroy: impl Fn(T),
) -> Result<(), EffectsError> {
    let result = flush();
    let stale = if result.is_ok() {
        std::mem::replace(active, next)
    } else {
        next
    };
    for item in stale {
        destroy(item);
    }
    // Destroy requests use the normal event-loop flush. A failed flush is
    // not approval to unregister the previously working set.
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn idle_policy_registration_failure_preserves_old_set_and_zero_can_be_reenabled() {
        let removed = RefCell::new(Vec::new());
        let destroy = |id| removed.borrow_mut().push(id);
        let mut active = vec![1, 2];
        assert!(
            replace(
                &mut active,
                vec![3],
                || Err(EffectsError::ChannelClosed),
                destroy
            )
            .is_err()
        );
        assert_eq!(active, [1, 2]);
        assert_eq!(*removed.borrow(), [3]);
        replace(&mut active, vec![], || Ok(()), destroy).unwrap();
        assert!(active.is_empty());
        assert_eq!(*removed.borrow(), [3, 1, 2]);
        replace(&mut active, vec![4], || Ok(()), destroy).unwrap();
        assert_eq!(active, [4]);
    }
}
