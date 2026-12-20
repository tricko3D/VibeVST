use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

pub struct Mailbox<T> {
    slot: AtomicPtr<T>,
}

unsafe impl<T: Send> Send for Mailbox<T> {}
unsafe impl<T: Send> Sync for Mailbox<T> {}

impl<T> Mailbox<T> {
    pub fn new() -> Mailbox<T> {
        Mailbox {
            slot: AtomicPtr::new(ptr::null_mut()),
        }
    }

    pub fn put(&self, value: Box<T>) -> Option<Box<T>> {
        let previous = self.slot.swap(Box::into_raw(value), Ordering::AcqRel);
        unsafe { boxed(previous) }
    }

    pub fn put_if_empty(&self, value: Box<T>) -> Result<(), Box<T>> {
        let raw = Box::into_raw(value);
        match self
            .slot
            .compare_exchange(ptr::null_mut(), raw, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => Ok(()),
            Err(_) => Err(unsafe { Box::from_raw(raw) }),
        }
    }

    pub fn take(&self) -> Option<Box<T>> {
        let previous = self.slot.swap(ptr::null_mut(), Ordering::AcqRel);
        unsafe { boxed(previous) }
    }

    pub fn is_empty(&self) -> bool {
        self.slot.load(Ordering::Acquire).is_null()
    }
}

impl<T> Default for Mailbox<T> {
    fn default() -> Mailbox<T> {
        Mailbox::new()
    }
}

impl<T> Drop for Mailbox<T> {
    fn drop(&mut self) {
        drop(self.take());
    }
}

unsafe fn boxed<T>(raw: *mut T) -> Option<Box<T>> {
    if raw.is_null() {
        None
    } else {
        Some(unsafe { Box::from_raw(raw) })
    }
}

#[cfg(test)]
mod tests {
    use super::Mailbox;

    #[test]
    fn put_if_empty_refuses_an_occupied_slot() {
        let mailbox = Mailbox::new();
        assert!(mailbox.put_if_empty(Box::new(1)).is_ok());
        assert_eq!(mailbox.put_if_empty(Box::new(2)), Err(Box::new(2)));
        assert_eq!(mailbox.take(), Some(Box::new(1)));
        assert!(mailbox.is_empty());
    }

    #[test]
    fn put_returns_the_unread_value() {
        let mailbox = Mailbox::new();
        assert_eq!(mailbox.put(Box::new("old")), None);
        assert_eq!(mailbox.put(Box::new("new")), Some(Box::new("old")));
        assert_eq!(mailbox.take(), Some(Box::new("new")));
    }
}
